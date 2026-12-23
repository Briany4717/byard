//! `[desktop]` in `byard.toml` (RFC-0083 §3): the services a project uses, and
//! what each may reach.

/// The `[desktop]` table.
///
/// ```toml
/// [desktop]
/// services = ["Clock", "Files", "Processes"]
///
/// [desktop.processes]
/// allow = ["checkupdates", "/usr/bin/grim"]
///
/// [desktop.files]
/// read = ["~/.config/desk/**"]
/// write = ["~/.config/desk/state.json"]
///
/// [desktop.sockets]
/// allow = ["$XDG_RUNTIME_DIR/my-daemon.sock"]
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopConfig {
    /// The services the program's views may inject.
    pub services: Vec<String>,
    /// `[desktop.processes] allow`: the programs `Processes` may start.
    pub programs: Vec<String>,
    /// `[desktop.files] read`: what `Files` may read.
    pub read: Vec<String>,
    /// `[desktop.files] write`: what `Files` may write.
    pub write: Vec<String>,
    /// `[desktop.sockets] allow`: the sockets `Sockets` may open.
    pub sockets: Vec<String>,
}
