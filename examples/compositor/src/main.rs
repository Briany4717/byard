//! Runs a small Wayland compositor whose windows, bars and panel are all drawn by
//! Byard, in one process.
//!
//! From the repository root, in a Wayland session:
//!
//! ```text
//! cargo run --release -p compositor -- foot
//! ```
//!
//! The session opens in a window of its own and touches nothing of the one it runs
//! in. With `--features console` and from a console, where there is no session at all, it
//! is the session: the screens, the keyboard and the mouse are its own, Ctrl+Alt+F1 to
//! F12 go to the others that there are, and Ctrl+Alt+Backspace ends it.
//! What follows `--` is opened in it, a program for each word.
//!
//! Refraction Shell is part of it: the same process, and the same surface. With
//! `--bare` first it is left out, and there is a dock in its place. The keys for the
//! windows begin with Alt, which the session outside leaves to programs, or with Super
//! after `--super`.

#[cfg(target_os = "linux")]
mod session {
    /// What was asked for when the compositor was started.
    #[byard::byard_controller]
    #[derive(Clone)]
    pub struct Session {
        pub programs: Vec<String>,
        pub bare: bool,
        pub keys: String,
    }

    #[byard::byard_controller]
    impl Session {
        /// The programs to open to begin with.
        fn programs(&self) -> Vec<String> {
            Vec::clone(&self.programs)
        }

        /// The key that what one does with the windows begins with.
        fn keys(&self) -> String {
            String::from(self.keys.as_str())
        }

        /// Whether the shell is left out.
        fn bare(&self) -> bool {
            self.bare
        }
    }
}

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // First of all: the process starts again in the session it is about to serve.
    let compositor = byard_compositor::Compositor::nested()?;
    eprintln!(
        "programs find this session at WAYLAND_DISPLAY={}",
        compositor.socket().to_string_lossy()
    );
    if compositor.is_console() {
        // What the system starts for this person, as the portals, finds the session too.
        let told = std::process::Command::new("dbus-update-activation-environment")
            .args([
                "--systemd",
                "WAYLAND_DISPLAY",
                "DISPLAY",
                "XDG_CURRENT_DESKTOP",
            ])
            .arg("XDG_SESSION_TYPE")
            .status();
        if let Err(why) = told {
            eprintln!("the services of the system do not know this session: {why}");
        }
    }
    let (mut bare, mut keys) = (false, "alt".to_string());
    let mut args = std::env::args().skip(1).peekable();
    while let Some(option) = args.next_if(|arg| arg.starts_with("--")) {
        match option.as_str() {
            "--bare" => bare = true,
            "--super" => keys = "super".to_string(),
            _ => return Err(format!("there is no option {option}").into()),
        }
    }
    let programs: Vec<String> = args.collect();
    let app = byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Compositor")
        .app_id("dev.byard.compositor")
        .size(1440, 900)
        .with(byard_desktop::services())
        .platform_view::<byard_webview::WebView>()
        .provide(session::Session {
            programs,
            bare,
            keys,
        });
    compositor.install(app).run()?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This example requires Linux and a Wayland session.");
}
