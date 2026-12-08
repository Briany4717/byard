//! The `System` capability (RFC-0073 §5): what lies outside the window.
//!
//! ```byld
//! inject System as system
//! Button("Docs") => system.openUrl("https://byard.dev")
//! Button("Save as") => system.saveFile({ name: "page.html" })
//!     ok path => { savePage(path) }
//! ```
//!
//! Five methods, all of them asynchronous from the view's point of view:
//!
//! ```text
//! system.openUrl(url)       -> ok when the platform took it
//! system.reveal(path)       -> ok when the file manager took it
//! system.openFile(opts)     -> List<Str>, empty when cancelled
//! system.saveFile(opts)     -> Str?, none when cancelled
//! system.pickFolder(opts)   -> Str?, none when cancelled
//! system.notify(n)          -> ok when posted; err denied when refused
//! system.badge(text)        -> ok on macOS dock / Windows taskbar; err unsupported on Linux
//! system.progress(fraction?) -> ok on macOS dock / Windows taskbar; err unsupported on Linux
//! ```
//!
//! `opts` is `{ title?, directory?, name?, types?: List<Str>, multiple?: Bool }`.
//! `n` is `{ title, body?, id? }`.
//!
//! ## Why `openUrl` has an allow-list
//!
//! An app that shows content it did not write (a web page, a message) must not
//! be able to make the app open `file:` or some custom scheme just by showing
//! a link. `http` and `https` are always allowed; anything else has to be
//! declared in `[system] open_schemes` in `byard.toml`, and a scheme that is
//! not is refused before the platform is asked. The list lives here rather
//! than in the caller because this is the one place that can enforce it.
//!
//! ## Why dialogs do not block
//!
//! The logic thread places the call and moves on; the panel is shown on the
//! platform's own thread (a sheet on macOS when there is a key window) and the
//! answer arrives as a reply, exactly like an HTTP response. With the
//! `dialogs` feature off, the panel methods answer `err unsupported` and the
//! `rfd` dependency is not compiled at all.

#[cfg(all(unix, not(target_os = "macos"), feature = "runtime-io"))]
use super::linux_portal;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use crate::bridge::{BoxFuture, Controller, HostValue};
use crate::cap::error;

/// The paths a scripted dialog answers with, shared between the test that
/// writes them and the [`System`] that reads them (RFC-0073 §5).
///
/// A `byard test` scenario answers a panel with `{ answer_dialog = [...] }`:
/// the step pushes the paths, the next panel call takes them. Empty means the
/// user cancelled.
#[derive(Clone, Debug, Default)]
pub struct DialogAnswers(Arc<Mutex<VecDeque<Vec<String>>>>);

impl DialogAnswers {
    /// A queue with no answers yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Queues what the next panel answers with. An empty list is a cancel.
    pub fn push(&self, paths: Vec<String>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push_back(paths);
    }

    /// Takes the next answer, or `None` when the script has run out.
    fn next(&self) -> Option<Vec<String>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
    }
}

/// Where a panel's answer comes from.
#[derive(Clone, Debug, Default)]
enum Panels {
    /// The platform's own dialog.
    #[default]
    Native,
    /// A test script.
    Scripted(DialogAnswers),
}

/// A notification to post through [`System::notify`](System) (RFC-0073 §5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notification {
    /// The notification's heading.
    pub title: String,
    /// Optional body text shown under the title.
    pub body: Option<String>,
    /// Optional identifier passed back to `on notification_click(id)`.
    pub id: Option<String>,
}

impl Notification {
    /// Reads `{ title, body?, id? }` from the record a view passed.
    fn from_host(value: &HostValue) -> Result<Self, HostValue> {
        let HostValue::Record(fields) = value else {
            return Err(error(
                "bad_argument",
                "notify takes a record, like { title: \"Done\", body: \"Saved\", id: \"save\" }",
            ));
        };
        let mut title: Option<String> = None;
        let mut body: Option<String> = None;
        let mut id: Option<String> = None;
        for (name, value) in fields {
            match name.as_str() {
                "title" => {
                    let HostValue::Str(s) = value else {
                        return Err(error("bad_argument", "`title` is a string"));
                    };
                    title = Some(s.clone());
                }
                "body" => body = text(value, name)?,
                "id" => id = text(value, name)?,
                other => {
                    return Err(error(
                        "bad_argument",
                        &format!("no notification field `{other}`; try title, body or id"),
                    ));
                }
            }
        }
        let Some(title) = title else {
            return Err(error("bad_argument", "notify requires a `title` string"));
        };
        Ok(Self { title, body, id })
    }
}

/// Why a [`SystemBridge`] call failed (RFC-0073 §5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemErrorKind {
    /// The user or system policy refused notification permission (`err` `denied`).
    Denied,
    /// The current platform or build has no equivalent (`err` `unsupported`).
    Unsupported,
    /// The platform call failed (`err` `failed`).
    Failed,
}

impl SystemErrorKind {
    /// The `kind` field exposed to `byld` `err` arms.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Denied => "denied",
            Self::Unsupported => "unsupported",
            Self::Failed => "failed",
        }
    }
}

/// An error returned by a [`SystemBridge`] implementation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemError {
    /// Machine-readable error kind.
    pub kind: SystemErrorKind,
    /// Human-readable explanation.
    pub message: String,
}

impl SystemError {
    /// Permission was denied by the user or OS policy.
    #[must_use]
    pub fn denied(message: impl Into<String>) -> Self {
        Self {
            kind: SystemErrorKind::Denied,
            message: message.into(),
        }
    }

    /// The platform has no equivalent for this operation.
    #[must_use]
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self {
            kind: SystemErrorKind::Unsupported,
            message: message.into(),
        }
    }

    /// The OS call failed.
    #[must_use]
    pub fn failed(message: impl Into<String>) -> Self {
        Self {
            kind: SystemErrorKind::Failed,
            message: message.into(),
        }
    }

    /// Converts into the standard capability error record `{ kind, message }`.
    #[must_use]
    pub fn into_host_value(self) -> HostValue {
        error(self.kind.as_str(), &self.message)
    }
}

/// Platform host operations for [`System`] that require a windowing session or
/// OS notification center: notifications, dock/taskbar badges and progress
/// indicators (RFC-0073 §5).
pub trait SystemBridge: Send + Sync {
    /// Posts `notification`, requesting permission on first use.
    fn notify(&self, notification: Notification) -> BoxFuture<'static, Result<(), SystemError>>;

    /// Sets or clears (`None`) the app's dock or taskbar badge label.
    fn set_badge(&self, text: Option<String>) -> BoxFuture<'static, Result<(), SystemError>>;

    /// Sets (`Some(0.0..=1.0)`) or clears (`None`) the dock or taskbar
    /// progress indicator.
    fn set_progress(&self, fraction: Option<f64>) -> BoxFuture<'static, Result<(), SystemError>>;
}

/// Linux XDG notification portal bridge (RFC-0073 §5): notifications use
/// `org.freedesktop.portal.Notification`, while dock/taskbar `badge` and
/// `progress` return `unsupported`.
#[cfg(all(unix, not(target_os = "macos"), feature = "runtime-io"))]
struct LinuxPortalBridge {
    client: Arc<linux_portal::PortalClient>,
}

#[cfg(all(unix, not(target_os = "macos"), feature = "runtime-io"))]
impl SystemBridge for LinuxPortalBridge {
    fn notify(&self, notification: Notification) -> BoxFuture<'static, Result<(), SystemError>> {
        let client = Arc::clone(&self.client);
        Box::pin(async move { client.notify(notification).await })
    }

    fn set_badge(&self, _text: Option<String>) -> BoxFuture<'static, Result<(), SystemError>> {
        Box::pin(async {
            Err(SystemError::unsupported(
                "dock and taskbar badges are not supported on Linux",
            ))
        })
    }

    fn set_progress(&self, _fraction: Option<f64>) -> BoxFuture<'static, Result<(), SystemError>> {
        Box::pin(async {
            Err(SystemError::unsupported(
                "dock and taskbar progress is not supported on Linux",
            ))
        })
    }
}

/// Builds a [`SystemBridge`] backed by the Linux XDG Notification portal,
/// invoking `on_click` with the notification `id` when clicked.
#[cfg(all(unix, not(target_os = "macos"), feature = "runtime-io"))]
#[must_use]
pub fn linux_notify_bridge(
    app_id: impl Into<String>,
    on_click: Arc<dyn Fn(String) + Send + Sync>,
) -> Arc<dyn SystemBridge> {
    Arc::new(LinuxPortalBridge {
        client: Arc::new(linux_portal::PortalClient::new(app_id.into(), on_click)),
    })
}

/// The `System` capability (RFC-0073 §5).
///
/// Holds the schemes `openUrl` may open besides `http` and `https`,
/// optionally a script that answers panels instead of the platform, and
/// optionally a [`SystemBridge`] for notifications, badges and progress.
#[derive(Clone, Default)]
pub struct System {
    /// `[system] open_schemes`, lowercase.
    open_schemes: Vec<String>,
    /// The panel backend.
    panels: Panels,
    /// Platform notification, badge and progress backend.
    bridge: Option<Arc<dyn SystemBridge>>,
}

impl std::fmt::Debug for System {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("System")
            .field("open_schemes", &self.open_schemes)
            .field("panels", &self.panels)
            .field("has_bridge", &self.bridge.is_some())
            .finish()
    }
}

/// The options a panel takes, read from the record a view passes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PanelOptions {
    /// The panel's title.
    pub title: Option<String>,
    /// The directory it starts in.
    pub directory: Option<String>,
    /// The name it starts with (a save panel's file name).
    pub name: Option<String>,
    /// The file types it offers, as extensions.
    pub types: Vec<String>,
    /// Whether several files may be picked.
    pub multiple: bool,
}

impl PanelOptions {
    /// Reads `opts`: a record, or nothing for the defaults.
    fn from_host(value: &HostValue) -> Result<Self, HostValue> {
        let mut opts = Self::default();
        let fields = match value {
            HostValue::Unit => return Ok(opts),
            HostValue::Record(fields) => fields,
            _ => {
                return Err(error(
                    "bad_argument",
                    "panel options are a record, like { title: \"Open\" }",
                ));
            }
        };
        for (name, value) in fields {
            match name.as_str() {
                "title" => opts.title = text(value, name)?,
                "directory" => opts.directory = text(value, name)?,
                "name" => opts.name = text(value, name)?,
                "types" => {
                    let HostValue::List(items) = value else {
                        return Err(error("bad_argument", "`types` is a list of extensions"));
                    };
                    for item in items {
                        let HostValue::Str(ty) = item else {
                            return Err(error("bad_argument", "`types` is a list of extensions"));
                        };
                        opts.types.push(ty.clone());
                    }
                }
                "multiple" => {
                    let HostValue::Bool(many) = value else {
                        return Err(error("bad_argument", "`multiple` is true or false"));
                    };
                    opts.multiple = *many;
                }
                other => {
                    return Err(error(
                        "bad_argument",
                        &format!(
                            "no panel option `{other}`; try title, directory, name, types or \
                             multiple"
                        ),
                    ));
                }
            }
        }
        Ok(opts)
    }
}

/// A string option, or none when it is absent.
fn text(value: &HostValue, name: &str) -> Result<Option<String>, HostValue> {
    match value {
        HostValue::Unit => Ok(None),
        HostValue::Str(s) => Ok(Some(s.clone())),
        _ => Err(error("bad_argument", &format!("`{name}` is a string"))),
    }
}

impl System {
    /// A capability that opens `http` and `https` and nothing else.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A capability that may also open each of `schemes`.
    #[must_use]
    pub fn with_open_schemes(mut self, schemes: impl IntoIterator<Item = String>) -> Self {
        self.open_schemes = schemes
            .into_iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        self
    }

    /// A capability whose panels take their answers from `answers` instead of
    /// the platform, which is what `byard test` uses (RFC-0073 §5).
    #[must_use]
    pub fn scripted(answers: DialogAnswers) -> Self {
        Self {
            open_schemes: Vec::new(),
            panels: Panels::Scripted(answers),
            bridge: None,
        }
    }

    /// Attaches a [`SystemBridge`] for notifications, badges and progress.
    #[must_use]
    pub fn with_bridge(mut self, bridge: Arc<dyn SystemBridge>) -> Self {
        self.bridge = Some(bridge);
        self
    }

    /// Whether `scheme` may be handed to the platform.
    #[must_use]
    pub fn allows(&self, scheme: &str) -> bool {
        let scheme = scheme.to_ascii_lowercase();
        matches!(scheme.as_str(), "http" | "https") || self.open_schemes.contains(&scheme)
    }

    /// Opens `url` with the platform's handler, after checking its scheme.
    fn open_url(&self, url: &str) -> Result<HostValue, HostValue> {
        let scheme = url_scheme(url).ok_or_else(|| {
            error(
                "bad_argument",
                "`openUrl` takes an absolute URL, like https://byard.dev",
            )
        })?;
        if !self.allows(&scheme) {
            return Err(error(
                "scheme_not_allowed",
                &format!(
                    "`{scheme}:` is not allowed; list it under [system] open_schemes in \
                     byard.toml"
                ),
            ));
        }
        hand_over(open_command(url)).map_err(|why| error("failed", &why))?;
        Ok(HostValue::Unit)
    }

    /// Shows `path` in the platform's file manager.
    fn reveal(path: &str) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let path = path.to_owned();
            Box::pin(async move {
                tokio::task::spawn_blocking(move || {
                    let uri = file_uri(&path);
                    if let Ok(status) = file_manager_reveal_command(&uri).status()
                        && status.success()
                    {
                        return Ok(HostValue::Unit);
                    }
                    hand_over(reveal_command(&path)).map_err(|why| error("failed", &why))?;
                    Ok(HostValue::Unit)
                })
                .await
                .map_err(|e| error("failed", &format!("the platform did not take it: {e}")))?
            })
        }
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            let result = hand_over(reveal_command(path))
                .map(|()| HostValue::Unit)
                .map_err(|why| error("failed", &why));
            Box::pin(async move { result })
        }
    }

    /// The paths an open panel answers with, empty when cancelled.
    async fn open_file(&self, opts: PanelOptions) -> Vec<String> {
        match &self.panels {
            Panels::Scripted(answers) => answers.next().unwrap_or_default(),
            Panels::Native => native_open(opts).await,
        }
    }

    /// The path a save panel answers with, none when cancelled.
    async fn save_file(&self, opts: PanelOptions) -> Option<String> {
        match &self.panels {
            Panels::Scripted(answers) => answers.next().and_then(|mut p| p.drain(..).next()),
            Panels::Native => native_save(opts).await,
        }
    }

    /// The folder a picker answers with, none when cancelled.
    async fn pick_folder(&self, opts: PanelOptions) -> Option<String> {
        match &self.panels {
            Panels::Scripted(answers) => answers.next().and_then(|mut p| p.drain(..).next()),
            Panels::Native => native_folder(opts).await,
        }
    }
}

/// The scheme of `url`, lowercase, when it is written as RFC 3986 says.
#[must_use]
pub fn url_scheme(url: &str) -> Option<String> {
    let (scheme, _) = url.split_once(':')?;
    let valid = scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then(|| scheme.to_ascii_lowercase())
}

/// Starts `command` and says whether the platform took it. The process is not
/// waited for: opening a browser is not something the app has an answer for.
fn hand_over(mut command: std::process::Command) -> Result<(), String> {
    command
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("the platform did not take it: {e}"))
}

/// The command that opens `url` with the platform's handler.
fn open_command(url: &str) -> std::process::Command {
    #[cfg(target_os = "macos")]
    {
        let mut command = std::process::Command::new("open");
        command.arg(url);
        command
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", "", url]);
        command
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(url);
        command
    }
}

/// Formats `path` as a `file://` URI for D-Bus `FileManager1.ShowItems`.
#[cfg(any(not(any(target_os = "macos", target_os = "windows")), test))]
fn file_uri(path: &str) -> String {
    use std::fmt::Write as _;

    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| std::path::PathBuf::from(path));
    let raw = resolved.to_string_lossy();
    let mut uri = String::from("file://");
    if !raw.starts_with('/') {
        uri.push('/');
    }
    for byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            uri.push(char::from(*byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

/// Calls `org.freedesktop.FileManager1.ShowItems` via `dbus-send` so the
/// Linux file manager opens the folder with the item selected.
#[cfg(any(not(any(target_os = "macos", target_os = "windows")), test))]
fn file_manager_reveal_command(uri: &str) -> std::process::Command {
    let mut command = std::process::Command::new("dbus-send");
    command.args([
        "--session",
        "--dest=org.freedesktop.FileManager1",
        "--type=method_call",
        "/org/freedesktop/FileManager1",
        "org.freedesktop.FileManager1.ShowItems",
        &format!("array:string:{uri}"),
        "string:",
    ]);
    command
}

/// The command that shows `path` in the platform's file manager.
fn reveal_command(path: &str) -> std::process::Command {
    #[cfg(target_os = "macos")]
    {
        let mut command = std::process::Command::new("open");
        command.arg("-R").arg(path);
        command
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = std::process::Command::new("explorer");
        command.arg(format!("/select,{path}"));
        command
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        // The file manager's own interface selects the file; a desktop without
        // it opens the containing folder, which is the same answer coarser.
        let parent = std::path::Path::new(path)
            .parent()
            .unwrap_or(std::path::Path::new("."));
        let mut command = std::process::Command::new("xdg-open");
        command.arg(parent);
        command
    }
}

/// A panel with the options applied.
#[cfg(feature = "dialogs")]
fn panel(opts: &PanelOptions) -> rfd::FileDialog {
    let mut dialog = rfd::FileDialog::new();
    if let Some(title) = &opts.title {
        dialog = dialog.set_title(title);
    }
    if let Some(directory) = &opts.directory {
        dialog = dialog.set_directory(directory);
    }
    if let Some(name) = &opts.name {
        dialog = dialog.set_file_name(name);
    }
    for ty in &opts.types {
        let extension = ty.strip_prefix('.').unwrap_or(ty);
        dialog = dialog.add_filter(ty, &[extension]);
    }
    dialog
}

/// Runs a blocking panel off the logic thread and answers with what it gave.
#[cfg(feature = "dialogs")]
async fn panel_answer<T: Send + 'static>(
    show: impl FnOnce() -> T + Send + 'static,
    cancelled: T,
) -> T {
    tokio::task::spawn_blocking(show).await.unwrap_or(cancelled)
}

#[cfg(feature = "dialogs")]
async fn native_open(opts: PanelOptions) -> Vec<String> {
    panel_answer(
        move || {
            let dialog = panel(&opts);
            let files = if opts.multiple {
                dialog.pick_files()
            } else {
                dialog.pick_file().map(|file| vec![file])
            };
            files
                .unwrap_or_default()
                .into_iter()
                .map(|file| file.display().to_string())
                .collect()
        },
        Vec::new(),
    )
    .await
}

#[cfg(feature = "dialogs")]
async fn native_save(opts: PanelOptions) -> Option<String> {
    panel_answer(
        move || {
            panel(&opts)
                .save_file()
                .map(|file| file.display().to_string())
        },
        None,
    )
    .await
}

#[cfg(feature = "dialogs")]
async fn native_folder(opts: PanelOptions) -> Option<String> {
    panel_answer(
        move || {
            panel(&opts)
                .pick_folder()
                .map(|folder| folder.display().to_string())
        },
        None,
    )
    .await
}

#[cfg(not(feature = "dialogs"))]
async fn native_open(_opts: PanelOptions) -> Vec<String> {
    Vec::new()
}

#[cfg(not(feature = "dialogs"))]
async fn native_save(_opts: PanelOptions) -> Option<String> {
    None
}

#[cfg(not(feature = "dialogs"))]
async fn native_folder(_opts: PanelOptions) -> Option<String> {
    None
}

/// Whether the `dialogs` feature is compiled in, so a caller can say why a
/// panel answers `unsupported` instead of silently cancelling.
#[must_use]
pub const fn dialogs_available() -> bool {
    cfg!(feature = "dialogs")
}

impl System {
    /// Posts `arg` as a notification through the attached [`SystemBridge`].
    fn invoke_notify(
        &self,
        arg: Option<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        let Some(arg) = arg else {
            return Box::pin(async {
                Err(error(
                    "bad_argument",
                    "`notify` takes { title, body?, id? }",
                ))
            });
        };
        let notification = match Notification::from_host(&arg) {
            Ok(n) => n,
            Err(e) => return Box::pin(async move { Err(e) }),
        };
        let Some(bridge) = self.bridge.clone() else {
            return Box::pin(async {
                Err(error(
                    "unsupported",
                    "notifications require a running window host",
                ))
            });
        };
        Box::pin(async move {
            bridge
                .notify(notification)
                .await
                .map(|()| HostValue::Unit)
                .map_err(SystemError::into_host_value)
        })
    }

    /// Sets or clears the dock or taskbar badge label.
    fn invoke_badge(
        &self,
        arg: Option<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        let text = match arg {
            None | Some(HostValue::Unit) => None,
            Some(HostValue::Str(s)) => (!s.is_empty()).then_some(s),
            Some(_) => {
                return Box::pin(async {
                    Err(error("bad_argument", "`badge` takes a string or none"))
                });
            }
        };
        let Some(bridge) = self.bridge.clone() else {
            return Box::pin(async { Err(error("unsupported", badge_unsupported_message())) });
        };
        Box::pin(async move {
            bridge
                .set_badge(text)
                .await
                .map(|()| HostValue::Unit)
                .map_err(SystemError::into_host_value)
        })
    }

    /// Sets or clears the dock or taskbar progress indicator.
    fn invoke_progress(
        &self,
        arg: Option<&HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        let fraction = match arg {
            None | Some(HostValue::Unit) => None,
            Some(HostValue::Float(f)) if f.is_finite() => Some(f.clamp(0.0, 1.0)),
            #[allow(clippy::cast_precision_loss)]
            Some(HostValue::Int(i)) => Some((*i as f64).clamp(0.0, 1.0)),
            Some(_) => {
                return Box::pin(async {
                    Err(error(
                        "bad_argument",
                        "`progress` takes a number between 0 and 1, or none",
                    ))
                });
            }
        };
        let Some(bridge) = self.bridge.clone() else {
            return Box::pin(async { Err(error("unsupported", progress_unsupported_message())) });
        };
        Box::pin(async move {
            bridge
                .set_progress(fraction)
                .await
                .map(|()| HostValue::Unit)
                .map_err(SystemError::into_host_value)
        })
    }
}

impl Controller for System {
    fn type_name(&self) -> &'static str {
        "System"
    }

    fn invoke(
        &self,
        method: &str,
        args: Vec<HostValue>,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        let mut args = args.into_iter();
        match method {
            "openUrl" => {
                let Some(HostValue::Str(url)) = args.next() else {
                    return Box::pin(async {
                        Err(error("bad_argument", "`openUrl` takes a URL string"))
                    });
                };
                let result = self.open_url(&url);
                Box::pin(async move { result })
            }
            "reveal" => {
                let Some(HostValue::Str(path)) = args.next() else {
                    return Box::pin(async {
                        Err(error("bad_argument", "`reveal` takes a path string"))
                    });
                };
                Self::reveal(&path)
            }
            "openFile" | "saveFile" | "pickFolder" => {
                let opts = match args.next() {
                    None | Some(HostValue::Unit) => Ok(PanelOptions::default()),
                    Some(value) => PanelOptions::from_host(&value),
                };
                let opts = match opts {
                    Ok(opts) => opts,
                    Err(error) => return Box::pin(async move { Err(error) }),
                };
                if !dialogs_available() {
                    return Box::pin(async {
                        Err(error(
                            "unsupported",
                            "the app was built without the `dialogs` feature",
                        ))
                    });
                }
                let this = self.clone();
                match method {
                    "openFile" => Box::pin(async move {
                        let paths = this.open_file(opts).await;
                        Ok(HostValue::List(
                            paths.into_iter().map(HostValue::Str).collect(),
                        ))
                    }),
                    "saveFile" => Box::pin(async move {
                        Ok(this
                            .save_file(opts)
                            .await
                            .map_or(HostValue::Unit, HostValue::Str))
                    }),
                    _ => Box::pin(async move {
                        Ok(this
                            .pick_folder(opts)
                            .await
                            .map_or(HostValue::Unit, HostValue::Str))
                    }),
                }
            }
            "notify" => self.invoke_notify(args.next()),
            "badge" => self.invoke_badge(args.next()),
            "progress" => self.invoke_progress(args.next().as_ref()),
            other => {
                let other = other.to_string();
                Box::pin(async move {
                    Err(error(
                        "unknown_method",
                        &format!(
                            "`System` has no method `{other}`; try openUrl, reveal, openFile, \
                             saveFile, pickFolder, notify, badge or progress"
                        ),
                    ))
                })
            }
        }
    }
}

fn badge_unsupported_message() -> &'static str {
    if cfg!(target_os = "linux") {
        "dock and taskbar badges are not supported on Linux"
    } else {
        "dock and taskbar badges require a running window host"
    }
}

fn progress_unsupported_message() -> &'static str {
    if cfg!(target_os = "linux") {
        "dock and taskbar progress is not supported on Linux"
    } else {
        "dock and taskbar progress require a running window host"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(system: &System, method: &str, args: Vec<HostValue>) -> Result<HostValue, HostValue> {
        pollster::block_on(system.invoke(method, args))
    }

    fn scheme_error(system: &System, url: &str) -> HostValue {
        call(system, "openUrl", vec![HostValue::Str(url.into())]).expect_err("refused")
    }

    #[test]
    fn http_and_https_need_no_declaration() {
        let system = System::new();
        assert!(system.allows("http"));
        assert!(system.allows("HTTPS"));
        assert!(!system.allows("file"));
    }

    #[test]
    fn a_declared_scheme_is_allowed_and_nothing_else_is() {
        let system = System::new().with_open_schemes(["mailto".to_string()]);
        assert!(system.allows("mailto"));
        assert!(system.allows("MAILTO"));
        assert!(!system.allows("file"));
        assert!(!system.allows("myapp"));
    }

    #[test]
    fn a_refused_scheme_never_reaches_the_platform() {
        // The error is the assertion: a `file:` URL would have opened Finder,
        // and the call returns before any command is made.
        for url in ["file:///etc/passwd", "myapp://x", "javascript:alert(1)"] {
            let error = scheme_error(&System::new(), url);
            assert_eq!(
                error.field("kind"),
                Some(&HostValue::Str("scheme_not_allowed".into())),
                "{url}: {error:?}"
            );
        }
        let system = System::new().with_open_schemes(["myapp".to_string()]);
        assert!(matches!(
            scheme_error(&system, "other://x").field("kind"),
            Some(HostValue::Str(kind)) if kind == "scheme_not_allowed"
        ));
    }

    #[test]
    fn a_string_with_no_scheme_is_a_bad_argument() {
        for url in ["byard.dev", "", "://x", "1http://x"] {
            let error = scheme_error(&System::new(), url);
            assert_eq!(
                error.field("kind"),
                Some(&HostValue::Str("bad_argument".into())),
                "{url}: {error:?}"
            );
        }
        assert_eq!(url_scheme("https://byard.dev").as_deref(), Some("https"));
        assert_eq!(url_scheme("MyApp://x").as_deref(), Some("myapp"));
        assert_eq!(url_scheme("mailto:a@b"), Some("mailto".to_string()));
        assert_eq!(url_scheme("no-colon"), None);
    }

    #[test]
    fn a_scripted_open_panel_answers_with_its_paths() {
        let answers = DialogAnswers::new();
        answers.push(vec!["/tmp/a.txt".into(), "/tmp/b.txt".into()]);
        let system = System::scripted(answers);
        let picked = call(
            &system,
            "openFile",
            vec![HostValue::Record(vec![(
                "multiple".into(),
                HostValue::Bool(true),
            )])],
        )
        .expect("answered");
        assert_eq!(
            picked,
            HostValue::List(vec![
                HostValue::Str("/tmp/a.txt".into()),
                HostValue::Str("/tmp/b.txt".into())
            ])
        );
    }

    #[test]
    fn a_scripted_save_or_folder_panel_answers_with_one_path_or_none() {
        let answers = DialogAnswers::new();
        answers.push(vec!["/tmp/saved.html".into()]);
        answers.push(Vec::new());
        let system = System::scripted(answers);
        assert_eq!(
            call(&system, "saveFile", vec![HostValue::Unit]).expect("answered"),
            HostValue::Str("/tmp/saved.html".into())
        );
        assert_eq!(
            call(&system, "pickFolder", vec![]).expect("cancelled"),
            HostValue::Unit
        );
    }

    #[test]
    fn panel_options_are_read_and_unknown_ones_are_refused() {
        let record = HostValue::Record(vec![
            ("title".into(), HostValue::Str("Open".into())),
            (
                "types".into(),
                HostValue::List(vec![HostValue::Str("html".into())]),
            ),
            ("multiple".into(), HostValue::Bool(true)),
        ]);
        let opts = PanelOptions::from_host(&record).expect("options");
        assert_eq!(opts.title.as_deref(), Some("Open"));
        assert_eq!(opts.types, ["html"]);
        assert!(opts.multiple);
        let error = PanelOptions::from_host(&HostValue::Record(vec![(
            "colour".into(),
            HostValue::Bool(true),
        )]))
        .expect_err("unknown option");
        assert_eq!(
            error.field("kind"),
            Some(&HostValue::Str("bad_argument".into()))
        );
    }

    #[test]
    fn an_unknown_method_names_the_ones_that_exist() {
        let error = call(&System::new(), "open", vec![]).expect_err("no such method");
        let HostValue::Str(message) = error.field("message").expect("message") else {
            panic!("expected a message");
        };
        assert!(message.contains("openUrl"), "{message}");
        assert!(message.contains("notify"), "{message}");
        assert!(message.contains("badge"), "{message}");
        assert!(message.contains("progress"), "{message}");
    }

    #[derive(Default)]
    struct SpyBridge {
        deny_notify: bool,
        notified: Mutex<Vec<Notification>>,
        badges: Mutex<Vec<Option<String>>>,
        progresses: Mutex<Vec<Option<f64>>>,
    }

    impl SystemBridge for SpyBridge {
        fn notify(
            &self,
            notification: Notification,
        ) -> BoxFuture<'static, Result<(), SystemError>> {
            let deny = self.deny_notify;
            if !deny {
                self.notified.lock().unwrap().push(notification);
            }
            Box::pin(async move {
                if deny {
                    Err(SystemError::denied("permission refused"))
                } else {
                    Ok(())
                }
            })
        }

        fn set_badge(&self, text: Option<String>) -> BoxFuture<'static, Result<(), SystemError>> {
            self.badges.lock().unwrap().push(text);
            Box::pin(async { Ok(()) })
        }

        fn set_progress(
            &self,
            fraction: Option<f64>,
        ) -> BoxFuture<'static, Result<(), SystemError>> {
            self.progresses.lock().unwrap().push(fraction);
            Box::pin(async { Ok(()) })
        }
    }

    #[test]
    fn notify_posts_via_bridge_and_reports_denied_when_refused() {
        let spy = Arc::new(SpyBridge::default());
        let sys = System::new().with_bridge(Arc::clone(&spy) as Arc<dyn SystemBridge>);
        let res = call(
            &sys,
            "notify",
            vec![HostValue::Record(vec![
                ("title".into(), HostValue::Str("Download complete".into())),
                ("body".into(), HostValue::Str("report.pdf".into())),
                ("id".into(), HostValue::Str("dl-1".into())),
            ])],
        );
        assert_eq!(res, Ok(HostValue::Unit));
        assert_eq!(
            *spy.notified.lock().unwrap(),
            vec![Notification {
                title: "Download complete".into(),
                body: Some("report.pdf".into()),
                id: Some("dl-1".into()),
            }]
        );

        let denied_spy = Arc::new(SpyBridge {
            deny_notify: true,
            ..Default::default()
        });
        let denied_sys = System::new().with_bridge(denied_spy);
        let err = call(
            &denied_sys,
            "notify",
            vec![HostValue::Record(vec![(
                "title".into(),
                HostValue::Str("Blocked".into()),
            )])],
        )
        .expect_err("denied");
        assert_eq!(
            err.field("kind"),
            Some(&HostValue::Str("denied".into())),
            "{err:?}"
        );
    }

    #[test]
    fn notify_validates_fields_and_requires_title() {
        let sys = System::new();
        for bad in [
            vec![],
            vec![HostValue::Str("hello".into())],
            vec![HostValue::Record(vec![(
                "body".into(),
                HostValue::Str("no title".into()),
            )])],
            vec![HostValue::Record(vec![
                ("title".into(), HostValue::Str("ok".into())),
                ("sound".into(), HostValue::Bool(true)),
            ])],
        ] {
            let err = call(&sys, "notify", bad).expect_err("bad argument");
            assert_eq!(
                err.field("kind"),
                Some(&HostValue::Str("bad_argument".into()))
            );
        }
    }

    #[test]
    fn badge_and_progress_forward_values_and_clear_on_empty_or_none() {
        let spy = Arc::new(SpyBridge::default());
        let sys = System::new().with_bridge(Arc::clone(&spy) as Arc<dyn SystemBridge>);

        assert_eq!(
            call(&sys, "badge", vec![HostValue::Str("3".into())]),
            Ok(HostValue::Unit)
        );
        assert_eq!(
            call(&sys, "badge", vec![HostValue::Str(String::new())]),
            Ok(HostValue::Unit)
        );
        assert_eq!(
            call(&sys, "badge", vec![HostValue::Unit]),
            Ok(HostValue::Unit)
        );
        assert_eq!(
            *spy.badges.lock().unwrap(),
            vec![Some("3".into()), None, None]
        );

        assert_eq!(
            call(&sys, "progress", vec![HostValue::Float(0.42)]),
            Ok(HostValue::Unit)
        );
        assert_eq!(
            call(&sys, "progress", vec![HostValue::Float(1.5)]),
            Ok(HostValue::Unit)
        );
        assert_eq!(
            call(&sys, "progress", vec![HostValue::Int(0)]),
            Ok(HostValue::Unit)
        );
        assert_eq!(
            call(&sys, "progress", vec![HostValue::Unit]),
            Ok(HostValue::Unit)
        );
        assert_eq!(call(&sys, "progress", vec![]), Ok(HostValue::Unit));
        assert_eq!(
            *spy.progresses.lock().unwrap(),
            vec![Some(0.42), Some(1.0), Some(0.0), None, None]
        );

        let bad_badge = call(&sys, "badge", vec![HostValue::Int(7)]).expect_err("bad");
        assert_eq!(
            bad_badge.field("kind"),
            Some(&HostValue::Str("bad_argument".into()))
        );
        let bad_progress =
            call(&sys, "progress", vec![HostValue::Float(f64::NAN)]).expect_err("bad");
        assert_eq!(
            bad_progress.field("kind"),
            Some(&HostValue::Str("bad_argument".into()))
        );
    }

    #[test]
    fn linux_reveal_formats_file_uri_and_dbus_call() {
        let uri = file_uri("/tmp/my file#1.txt");
        assert!(uri.starts_with("file:///"), "{uri}");
        assert!(uri.ends_with("/tmp/my%20file%231.txt"), "{uri}");

        let cmd = file_manager_reveal_command(&uri);
        assert_eq!(cmd.get_program(), "dbus-send");
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        assert!(args.contains(&"org.freedesktop.FileManager1.ShowItems".into()));
        assert!(args.contains(&format!("array:string:{uri}").into()));
    }
}
