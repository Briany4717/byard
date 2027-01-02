//! What a shell asks of the desktop, as controllers a view injects (RFC-0083).
//!
//! A project says which services it uses in the `[desktop]` table of its
//! `byard.toml`. `byard run`, `byard dev` and the rest of the command have them
//! at hand; a program with a Rust half takes them with one call:
//!
//! ```rust,ignore
//! byard::App::new("desk").with(byard_desktop::services()).run()
//! ```
//!
//! An app that does not name this crate links none of it.
//!
//! No service has a thread. Each is tasks on the pool that runs every
//! controller, and while nothing changes nothing wakes.

// What the services share is written for all of them: with some left out, what
// is only the others' is not a mistake.
#![cfg_attr(
    not(all(
        feature = "apps",
        feature = "audio",
        feature = "bluetooth",
        feature = "clock",
        feature = "commands",
        feature = "files",
        feature = "guest",
        feature = "network",
        feature = "notifications",
        feature = "mail",
        feature = "media",
        feature = "power",
        feature = "processes",
        feature = "sockets",
        feature = "terminal",
        feature = "video",
        feature = "windows"
    )),
    allow(dead_code, unused_imports)
)]

// What the macros write names `::byard`, the crate an app depends on. This one
// is below it, and what they need of it is all in `byard-core`.
extern crate byard_core as byard;

mod error;
#[cfg(all(
    test,
    target_os = "linux",
    feature = "audio",
    feature = "bluetooth",
    feature = "clock",
    feature = "commands",
    feature = "files",
    feature = "network",
    feature = "notifications",
    feature = "mail",
    feature = "media",
    feature = "power",
    feature = "processes",
    feature = "sockets",
    feature = "windows"
))]
mod rest;
pub mod scene;
mod services;
mod shared;
mod status;
#[cfg(test)]
mod testing;

#[cfg(all(
    target_os = "linux",
    any(
        feature = "bluetooth",
        feature = "media",
        feature = "network",
        feature = "notifications",
        feature = "power"
    )
))]
mod dbus;
#[cfg(all(
    unix,
    any(feature = "apps", feature = "processes", feature = "commands")
))]
mod ending;
#[cfg(any(feature = "apps", feature = "processes", feature = "sockets"))]
mod lines;
#[cfg(any(
    feature = "audio",
    feature = "bluetooth",
    feature = "files",
    feature = "icons",
    feature = "media",
    feature = "network",
    feature = "power",
    feature = "processes",
    feature = "sockets"
))]
mod paths;
/// The watcher of `Files`, which other services wait for a server, a bus or a
/// directory with.
#[cfg(any(
    feature = "audio",
    feature = "files",
    all(
        target_os = "linux",
        any(
            feature = "bluetooth",
            feature = "icons",
            feature = "media",
            feature = "network",
            feature = "power"
        )
    )
))]
#[path = "files/watch.rs"]
mod watch;

#[cfg(feature = "audio")]
mod audio;
#[cfg(all(
    unix,
    not(target_os = "macos"),
    any(
        feature = "bluetooth",
        feature = "media",
        feature = "network",
        feature = "power"
    )
))]
mod text;

#[cfg(feature = "bluetooth")]
mod bluetooth;
#[cfg(feature = "clock")]
mod clock;
#[cfg(feature = "commands")]
mod commands;
#[cfg(feature = "files")]
mod files;
#[cfg(all(unix, feature = "guest"))]
mod guest;
#[cfg(feature = "login")]
mod login;
#[cfg(feature = "mail")]
mod mail;
#[cfg(feature = "media")]
mod media;
#[cfg(feature = "network")]
mod network;
#[cfg(feature = "notifications")]
mod notifications;
#[cfg(feature = "power")]
mod power;
#[cfg(any(feature = "processes", all(feature = "apps", target_os = "linux")))]
mod processes;
#[cfg(feature = "sockets")]
mod sockets;
#[cfg(feature = "terminal")]
mod terminal;
#[cfg(feature = "video")]
mod video;
#[cfg(feature = "windows")]
mod windows;

#[cfg(feature = "audio")]
pub use audio::{Audio, AudioDevice, AudioStream};
#[cfg(feature = "bluetooth")]
pub use bluetooth::{Bluetooth, BluetoothDevice};
#[cfg(feature = "clock")]
pub use clock::Clock;
#[cfg(feature = "commands")]
pub use commands::{Command, Commands, Instance, call};
pub use error::ServiceError;
#[cfg(feature = "files")]
pub use files::{Entry, Files, JsonFile};
#[cfg(all(unix, feature = "guest"))]
pub use guest::AppView;
#[cfg(feature = "login")]
pub use login::Login;
#[cfg(feature = "mail")]
pub use mail::{Letter, LetterFile, Mail, MailAccount, MailItem};
#[cfg(feature = "media")]
pub use media::{Media, Playback, Player};
#[cfg(feature = "network")]
pub use network::{Connection, Network, Reach, WifiNetwork};
#[cfg(feature = "notifications")]
pub use notifications::{Notification, NotificationAction, Notifications, Urgency};
#[cfg(feature = "power")]
pub use power::{Backlight, Battery, Charge, Power, Profiles};
#[cfg(feature = "processes")]
pub use processes::{Output, Processes, Run};
pub use scene::Scene;
pub use services::{Desktop, Played, link, offered, services};
#[cfg(feature = "sockets")]
pub use sockets::Sockets;
pub use status::{ServiceState, ServiceStatus};
#[cfg(feature = "terminal")]
pub use terminal::TerminalView;
#[cfg(feature = "video")]
pub use video::Video;
#[cfg(feature = "windows")]
pub use windows::{OpenWindow, OpenWindows, Workspace, Workspaces};

#[cfg(feature = "apps")]
mod apps;
#[cfg(feature = "apps")]
pub use apps::{App, AppAction, Apps};
#[cfg(any(feature = "icons", feature = "mail"))]
mod xdg;

#[cfg(feature = "icons")]
mod icons;

#[cfg(feature = "icons")]
pub use icons::{Channels, Picture, clear_icons};
