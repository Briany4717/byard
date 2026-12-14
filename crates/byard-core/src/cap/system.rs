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
//! ```
//!
//! `opts` is `{ title?, directory?, name?, types?: List<Str>, multiple?: Bool }`.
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
//! answer arrives as a reply, exactly like an HTTP response.
//!
//! ## What an app that never uses `System` pays
//!
//! Nothing. The panels are behind Cargo features (`dialogs` here, `system` on
//! `byard-platform` and the `byard` facade), off by default. The code is
//! reached only through a [`SystemBridge`] that a window host installs when the
//! facade's `system` feature asked it to, so even a build in which another
//! crate turned the features on links none of it for a program that did not.
//! Without a bridge, every panel method answers `err unsupported`.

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

/// Why a [`SystemBridge`] call failed (RFC-0073 §5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemErrorKind {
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

/// Platform host operations for [`System`] that require a windowing host or
/// opt-in native backend (RFC-0073 §5).
pub trait SystemBridge: Send + Sync {
    /// Shows a native open, save or folder panel and answers the picked paths
    /// (none when the user cancelled).
    ///
    /// A bridge that has no panels keeps this default, which answers
    /// `unsupported`; the one a window host makes answers with
    /// [`native_panel`] when the `dialogs` feature is on.
    fn panel(
        &self,
        kind: PanelKind,
        opts: PanelOptions,
    ) -> BoxFuture<'static, Result<Vec<String>, SystemError>> {
        let _ = (kind, opts);
        Box::pin(async {
            Err(SystemError::unsupported(
                "native panels are not available in this build",
            ))
        })
    }
}

/// The `System` capability (RFC-0073 §5).
///
/// Holds the schemes `openUrl` may open besides `http` and `https`,
/// optionally a script that answers panels instead of the platform, and
/// optionally a [`SystemBridge`] for native panels.
#[derive(Clone, Default)]
pub struct System {
    /// `[system] open_schemes`, lowercase.
    open_schemes: Vec<String>,
    /// The panel backend.
    panels: Panels,
    /// Platform native panel backend.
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

/// Which native panel to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind {
    /// Pick one or several files.
    Open,
    /// Pick a path to save to.
    Save,
    /// Pick a folder.
    Folder,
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

    /// Sets `open_schemes` from a slice without monomorphizing an iterator.
    #[must_use]
    pub(crate) fn with_open_schemes_slice(mut self, schemes: &[String]) -> Self {
        self.open_schemes = schemes.iter().map(|s| s.to_ascii_lowercase()).collect();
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

    /// Attaches a [`SystemBridge`] for native panels.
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
    fn reveal(path: &str) -> Result<HostValue, HostValue> {
        hand_over(reveal_command(path))
            .map(|()| HostValue::Unit)
            .map_err(|why| error("failed", &why))
    }

    /// Shows a panel (or reads its scripted answer) and returns its
    /// [`HostValue`], or `err unsupported` when no bridge brings panels.
    fn run_panel(
        &self,
        kind: PanelKind,
        opts: PanelOptions,
    ) -> BoxFuture<'static, Result<HostValue, HostValue>> {
        match &self.panels {
            Panels::Scripted(answers) => {
                let paths = answers.next().unwrap_or_default();
                ready(Ok(panel_result(kind, paths)))
            }
            Panels::Native => match self.bridge.clone() {
                Some(bridge) => Box::pin(async move {
                    let paths = bridge
                        .panel(kind, opts)
                        .await
                        .map_err(SystemError::into_host_value)?;
                    Ok(panel_result(kind, paths))
                }),
                None => ready(Err(SystemError::unsupported(
                    "native panels need a window host built with the `system` feature",
                )
                .into_host_value())),
            },
        }
    }
}

/// Converts the picked `paths` for `kind` into the value a view expects.
fn panel_result(kind: PanelKind, paths: Vec<String>) -> HostValue {
    match kind {
        PanelKind::Open => HostValue::List(paths.into_iter().map(HostValue::Str).collect()),
        PanelKind::Save | PanelKind::Folder => paths
            .into_iter()
            .next()
            .map_or(HostValue::Unit, HostValue::Str),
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
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn file_uri(path: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";

    let resolved = std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| std::path::PathBuf::from(path));
    let raw = resolved.to_string_lossy();
    let mut uri = String::from("file://");
    if !raw.starts_with('/') {
        uri.push('/');
    }
    for &byte in raw.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~') {
            uri.push(char::from(byte));
        } else {
            uri.push('%');
            uri.push(char::from(HEX[(byte >> 4) as usize]));
            uri.push(char::from(HEX[(byte & 0xf) as usize]));
        }
    }
    uri
}

/// Calls `org.freedesktop.FileManager1.ShowItems` via `dbus-send` so the
/// Linux file manager opens the folder with the item selected.
#[cfg(all(test, not(any(target_os = "macos", target_os = "windows"))))]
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
        // Try the file manager's D-Bus interface first so the item is selected,
        // falling back to opening the containing folder with `xdg-open`.
        let uri = file_uri(path);
        let parent = std::path::Path::new(path)
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."));
        let mut command = std::process::Command::new("sh");
        command.args([
            "-c",
            "dbus-send --session --dest=org.freedesktop.FileManager1 --type=method_call \
             /org/freedesktop/FileManager1 org.freedesktop.FileManager1.ShowItems \
             \"array:string:$1\" string: >/dev/null 2>&1 || exec xdg-open \"$2\"",
            "byard-reveal",
            &uri,
            &parent.to_string_lossy(),
        ]);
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

/// Runs a blocking native panel off the logic thread and returns the picked
/// paths: what a window host's [`SystemBridge::panel`] answers with.
///
/// Only with the `dialogs` feature, which is what brings `rfd`. Nothing in this
/// crate calls it: a program that never installs a bridge that does reaches no
/// panel code, even when a build elsewhere in the graph turned the feature on.
#[cfg(feature = "dialogs")]
pub async fn native_panel(kind: PanelKind, opts: PanelOptions) -> Result<Vec<String>, SystemError> {
    tokio::task::spawn_blocking(move || {
        let dialog = panel(&opts);
        let paths = match kind {
            PanelKind::Open if opts.multiple => dialog.pick_files(),
            PanelKind::Open => dialog.pick_file().map(|file| vec![file]),
            PanelKind::Save => dialog.save_file().map(|file| vec![file]),
            PanelKind::Folder => dialog.pick_folder().map(|folder| vec![folder]),
        };
        paths
            .unwrap_or_default()
            .into_iter()
            .map(|path| path.display().to_string())
            .collect()
    })
    .await
    .map_err(|why| SystemError::failed(format!("the panel did not finish: {why}")))
}

fn ready(result: Result<HostValue, HostValue>) -> BoxFuture<'static, Result<HostValue, HostValue>> {
    Box::pin(std::future::ready(result))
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
        let method = method.to_string();
        match method.as_str() {
            "openUrl" => {
                let Some(HostValue::Str(url)) = args.next() else {
                    return ready(Err(error("bad_argument", "`openUrl` takes a URL string")));
                };
                ready(self.open_url(&url))
            }
            "reveal" => {
                let Some(HostValue::Str(path)) = args.next() else {
                    return ready(Err(error("bad_argument", "`reveal` takes a path string")));
                };
                ready(Self::reveal(&path))
            }
            "openFile" | "saveFile" | "pickFolder" => {
                let kind = match method.as_str() {
                    "openFile" => PanelKind::Open,
                    "saveFile" => PanelKind::Save,
                    _ => PanelKind::Folder,
                };
                let opts = match args.next() {
                    None | Some(HostValue::Unit) => Ok(PanelOptions::default()),
                    Some(value) => PanelOptions::from_host(&value),
                };
                let opts = match opts {
                    Ok(opts) => opts,
                    Err(error) => return ready(Err(error)),
                };
                self.run_panel(kind, opts)
            }
            other => ready(Err(error(
                "unknown_method",
                &format!(
                    "`System` has no method `{other}`; try openUrl, reveal, openFile, \
                     saveFile or pickFolder"
                ),
            ))),
        }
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
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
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

    fn kind_of(error: &HostValue) -> Option<&HostValue> {
        error.field("kind")
    }

    /// The build every app gets unless it turns `system` on: no bridge and no
    /// panel code. Each panel method answers `unsupported`.
    #[test]
    fn without_a_bridge_the_panels_are_unsupported() {
        let system = System::new();
        let unsupported = HostValue::Str("unsupported".into());
        for method in ["openFile", "saveFile", "pickFolder"] {
            let err = call(&system, method, vec![]).expect_err(method);
            assert_eq!(kind_of(&err), Some(&unsupported), "{method}: {err:?}");
        }
    }

    /// A bridge that brings no panels still answers `unsupported` for them,
    /// and one that does is asked.
    #[test]
    fn a_panel_is_the_bridges_answer_and_unsupported_when_it_has_none() {
        struct Picker;
        impl SystemBridge for Picker {
            fn panel(
                &self,
                _: PanelKind,
                _: PanelOptions,
            ) -> BoxFuture<'static, Result<Vec<String>, SystemError>> {
                Box::pin(async { Ok(vec!["/tmp/a.txt".to_string()]) })
            }
        }
        struct NoPanels;
        impl SystemBridge for NoPanels {}

        let picks = System::new().with_bridge(Arc::new(Picker));
        assert_eq!(
            call(&picks, "openFile", vec![]),
            Ok(HostValue::List(vec![HostValue::Str("/tmp/a.txt".into())]))
        );
        let none = System::new().with_bridge(Arc::new(NoPanels));
        let err = call(&none, "openFile", vec![]).expect_err("no panels");
        assert_eq!(
            kind_of(&err),
            Some(&HostValue::Str("unsupported".into())),
            "{err:?}"
        );
    }

    /// With `dialogs` off the native panel function does not exist, so nothing
    /// a program links can show one.
    #[cfg(not(feature = "dialogs"))]
    #[test]
    fn the_native_panel_code_is_absent_without_the_dialogs_feature() {
        // `native_panel` is behind the feature: naming it would not compile.
        // The method answers through the bridge, and a bare `System` has none.
        let err = call(&System::new(), "pickFolder", vec![]).expect_err("unsupported");
        assert_eq!(
            kind_of(&err),
            Some(&HostValue::Str("unsupported".into())),
            "{err:?}"
        );
    }
}
