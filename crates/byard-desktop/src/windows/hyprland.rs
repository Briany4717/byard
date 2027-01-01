//! What Hyprland says on its own sockets and no protocol does: the workspace of
//! each window, which ask to be looked at, and the way to send one elsewhere.
//!
//! One socket tells what happens and the other answers questions. Nothing is
//! asked until something that changes the answer happened.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;

use super::Workspace;
use crate::ServiceError;

/// The code of the protocol that says the address of a window.
pub(super) mod mapping {
    #![allow(
        dead_code,
        non_camel_case_types,
        unused_imports,
        unused_qualifications,
        clippy::all,
        clippy::pedantic,
        missing_docs,
        reason = "written by wayland-scanner"
    )]

    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_protocols::ext::foreign_toplevel_list::v1::client::*;
    use wayland_protocols_wlr::foreign_toplevel::v1::client::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        use wayland_protocols::ext::foreign_toplevel_list::v1::client::__interfaces::*;
        use wayland_protocols_wlr::foreign_toplevel::v1::client::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocols/hyprland-toplevel-mapping-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocols/hyprland-toplevel-mapping-v1.xml");
}

/// What is known of the windows and the workspaces.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Desk {
    /// Whether it has answered, or will not.
    pub heard: bool,
    /// The workspace of each window, by its address.
    pub windows: HashMap<u64, i64>,
    /// The windows that ask to be looked at.
    pub urgent: HashSet<u64>,
    /// In the order a person would count them.
    pub spaces: Vec<Space>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Space {
    id: i64,
    name: Arc<str>,
    screen: Arc<str>,
    windows: i64,
    active: bool,
    focused: bool,
}

/// The name that every special workspace begins with. It is one that is called
/// over the others, and is in no list of them.
const SPECIAL: &str = "special";

impl Desk {
    /// The workspaces, as a view is given them.
    pub fn workspaces(&self) -> Vec<Arc<Workspace>> {
        let urgent: HashSet<i64> = self
            .urgent
            .iter()
            .filter_map(|window| self.windows.get(window).copied())
            .collect();
        let shown = |space: &Space| Workspace {
            id: space.id.to_string().into(),
            name: Arc::clone(&space.name),
            screen: Some(Arc::clone(&space.screen)),
            active: space.active,
            focused: Some(space.focused),
            urgent: urgent.contains(&space.id),
            hidden: space.name.starts_with(SPECIAL),
            windows: Some(space.windows),
        };
        self.spaces.iter().map(shown).map(Arc::new).collect()
    }
}

#[derive(Deserialize)]
struct Named {
    id: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Monitor {
    focused: bool,
    active_workspace: Named,
    special_workspace: Named,
}

#[derive(Deserialize)]
struct Counted {
    id: i64,
    name: String,
    monitor: String,
    windows: i64,
}

#[derive(Deserialize)]
struct Client {
    address: String,
    workspace: Named,
}

/// Where Hyprland answers, if this session is its.
pub(super) fn sockets() -> Option<PathBuf> {
    let signature = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(Path::new(&runtime).join("hypr").join(signature))
}

/// An address, as every place writes one: with `0x` or without.
pub(super) fn address(text: &str) -> Option<u64> {
    u64::from_str_radix(text.strip_prefix("0x").unwrap_or(text), 16).ok()
}

/// Asks `question` and returns the answer.
async fn ask(sockets: &Path, question: &str) -> io::Result<String> {
    let mut socket = UnixStream::connect(sockets.join(".socket.sock")).await?;
    socket.write_all(question.as_bytes()).await?;
    let mut answer = Vec::new();
    socket.read_to_end(&mut answer).await?;
    String::from_utf8(answer).map_err(io::Error::other)
}

/// The next of the answers that were asked for together.
fn next<'a, T: Deserialize<'a>>(rest: &mut &'a str) -> io::Result<T> {
    let mut values = serde_json::Deserializer::from_str(rest).into_iter::<T>();
    let value = values
        .next()
        .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))??;
    let read = values.byte_offset();
    *rest = &rest[read..];
    Ok(value)
}

/// Asks how everything is, in one question, and writes it in `desk`.
async fn look(sockets: &Path, desk: &watch::Sender<Desk>) -> io::Result<()> {
    let said = ask(sockets, "[[BATCH]]j/monitors;j/workspaces;j/clients").await?;
    let mut rest = said.as_str();
    let monitors: Vec<Monitor> = next(&mut rest)?;
    let spaces: Vec<Counted> = next(&mut rest)?;
    let clients: Vec<Client> = next(&mut rest)?;

    let windows: HashMap<u64, i64> = clients
        .iter()
        .filter_map(|c| Some((address(&c.address)?, c.workspace.id)))
        .collect();
    let shows = |m: &Monitor, id| m.active_workspace.id == id || m.special_workspace.id == id;
    let space = |space: Counted| Space {
        id: space.id,
        active: monitors.iter().any(|m| shows(m, space.id)),
        focused: monitors.iter().any(|m| m.focused && shows(m, space.id)),
        name: space.name.into(),
        screen: space.monitor.into(),
        windows: space.windows,
    };
    let mut spaces: Vec<Space> = spaces.into_iter().map(space).collect();
    // The numbered ones count up from 1, and the named ones down from below 0
    // as they are made.
    spaces.sort_unstable_by_key(|space| (space.id < 0, space.id.unsigned_abs()));

    desk.send_if_modified(|now| {
        let new = !now.heard || now.windows != windows || now.spaces != spaces;
        now.urgent.retain(|window| windows.contains_key(window));
        now.heard = true;
        now.windows = windows;
        now.spaces = spaces;
        new
    });
    Ok(())
}

/// What `line` says happened.
enum Happened {
    /// Something that changes what was asked.
    Else,
    Urgent(u64),
    Looked(u64),
    /// Nothing that matters here.
    Nothing,
}

fn happened(line: &[u8]) -> Happened {
    // A title can be cut in the middle of a character, and no title is read.
    let line = String::from_utf8_lossy(line.trim_ascii_end());
    let Some((what, of)) = line.split_once(">>") else {
        return Happened::Nothing;
    };
    let window = |as_what: fn(u64) -> Happened| address(of).map_or(Happened::Nothing, as_what);
    match what {
        "urgent" => window(Happened::Urgent),
        "activewindowv2" => window(Happened::Looked),
        "workspacev2" | "focusedmonv2" | "openwindow" | "closewindow" | "movewindowv2"
        | "createworkspacev2" | "destroyworkspacev2" | "moveworkspacev2" | "renameworkspace"
        | "activespecialv2" | "monitoraddedv2" | "monitorremovedv2" => Happened::Else,
        _ => Happened::Nothing,
    }
}

/// Follows Hyprland at `sockets`, or does nothing for as long as it is let.
pub(super) async fn beside(sockets: Option<&Path>, desk: &watch::Sender<Desk>) {
    match sockets {
        Some(sockets) => follow(sockets, desk).await,
        None => std::future::pending().await,
    }
}

/// Keeps `desk` as Hyprland is for as long as it runs. Without it there is no
/// more than what the protocols say, which `desk` is told at once.
async fn follow(sockets: &Path, desk: &watch::Sender<Desk>) {
    let Err(_gone) = read(sockets, desk).await;
    desk.send_replace(Desk {
        heard: true,
        ..Desk::default()
    });
    std::future::pending::<()>().await;
}

/// Keeps `desk` as Hyprland is, until it does not answer.
pub(super) async fn read(sockets: &Path, desk: &watch::Sender<Desk>) -> io::Result<Infallible> {
    // Before the first question, so nothing happens in between unheard.
    let events = UnixStream::connect(sockets.join(".socket2.sock")).await?;
    let mut events = BufReader::new(events);
    let mut line = Vec::new();
    let mut stale = true;
    loop {
        // What came together is answered with one question.
        if stale && !events.buffer().contains(&b'\n') {
            look(sockets, desk).await?;
            stale = false;
        }
        line.clear();
        if events.read_until(b'\n', &mut line).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        match happened(&line) {
            Happened::Else => stale = true,
            Happened::Urgent(window) => {
                desk.send_if_modified(|now| now.urgent.insert(window));
            }
            Happened::Looked(window) => {
                desk.send_if_modified(|now| now.urgent.remove(&window));
            }
            Happened::Nothing => {}
        }
    }
}

/// Does `lua`, as Hyprland takes it since its configuration is Lua, or `old`, as
/// one configured the way before takes it. Each refuses the other's as a whole.
async fn dispatch(sockets: &Path, lua: &str, old: &str) -> Result<(), ServiceError> {
    let refused = |e: io::Error| ServiceError::refused(e.to_string());
    let said = ask(sockets, &format!("dispatch {lua}"))
        .await
        .map_err(refused)?;
    if said.trim() == "ok" {
        return Ok(());
    }
    let again = ask(sockets, &format!("dispatch {old}"))
        .await
        .map_err(refused)?;
    if again.trim() == "ok" {
        return Ok(());
    }
    Err(ServiceError::refused(said.trim()))
}

/// How Hyprland is told of the workspace `id`: by its number, or by its name
/// when it has none that a person gave it.
async fn called(sockets: &Path, id: String) -> Result<String, ServiceError> {
    let gone = |id| Err(ServiceError::Gone { id });
    let Ok(number) = id.parse::<i64>() else {
        return gone(id);
    };
    if number > 0 {
        return Ok(id);
    }
    let refused = |e: io::Error| ServiceError::refused(e.to_string());
    let said = ask(sockets, "j/workspaces").await.map_err(refused)?;
    let spaces: Vec<Counted> = next(&mut said.as_str()).map_err(refused)?;
    match spaces.into_iter().find(|space| space.id == number) {
        Some(space) if space.name.starts_with(SPECIAL) => Ok(space.name),
        Some(space) => Ok(format!("name:{}", space.name)),
        None => gone(id),
    }
}

/// `text` between the quotes of Lua.
fn quoted(text: &str) -> String {
    let mut all = String::with_capacity(text.len() + 2);
    all.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => all.extend(['\\', c]),
            '\n' => all.push_str("\\n"),
            '\r' => all.push_str("\\r"),
            '\0' => all.push_str("\\0"),
            c => all.push(c),
        }
    }
    all.push('"');
    all
}

/// Goes to the workspace `id`.
pub(super) async fn go(sockets: &Path, id: String) -> Result<(), ServiceError> {
    let space = called(sockets, id).await?;
    let lua = format!("hl.dsp.focus({{ workspace = {} }})", quoted(&space));
    dispatch(sockets, &lua, &format!("workspace {space}")).await
}

/// Sends the window `window` to the workspace `id`, and stays here.
pub(super) async fn send(sockets: &Path, window: String, id: String) -> Result<(), ServiceError> {
    let Some(at) = address(&window) else {
        return Err(ServiceError::Gone { id: window });
    };
    let space = called(sockets, id).await?;
    let lua = format!(
        "hl.dsp.window.move({{ workspace = {}, window = \"address:0x{at:x}\", follow = false }})",
        quoted(&space)
    );
    let old = format!("movetoworkspacesilent {space},address:0x{at:x}");
    dispatch(sockets, &lua, &old).await
}
