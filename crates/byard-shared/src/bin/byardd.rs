//! Serve a suite's prebuilt, generation-matched theme and atlas files on Unix.
#[cfg(unix)]
use byard_shared::{
    atlas_shared::{MappedGlyphAtlas, MappedIconAtlas},
    paths,
    theme_snapshot::MappedThemeSnapshot,
};
#[cfg(unix)]
use std::path::PathBuf;

#[cfg(unix)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut socket_override: Option<PathBuf> = None;
    let mut runtime_override: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("byardd - Byard shared resource daemon");
                println!("Usage: byardd [--runtime-dir <dir>] [--socket <path>]");
                return Ok(());
            }
            "--version" | "-V" => {
                println!("byardd {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--socket" => {
                let Some(val) = args.next() else {
                    return Err("missing value for --socket".into());
                };
                socket_override = Some(PathBuf::from(val));
            }
            "--runtime-dir" => {
                let Some(val) = args.next() else {
                    return Err("missing value for --runtime-dir".into());
                };
                runtime_override = Some(PathBuf::from(val));
            }
            other => {
                return Err(format!("unknown argument: {other}").into());
            }
        }
    }

    let signals = shutdown_signals()?;
    let runtime_dir = match runtime_override {
        Some(dir) => {
            paths::ensure_private_dir(&dir)?;
            dir
        }
        None => paths::runtime_dir()?,
    };
    let socket_path = socket_override.unwrap_or_else(|| runtime_dir.join("byardd.sock"));
    let theme_path = runtime_dir.join("theme.byth");
    let glyph_path = runtime_dir.join("glyphs.byga");
    let icon_path = runtime_dir.join("icons.byia");

    #[cfg(unix)]
    {
        use byard_shared::ipc::{DaemonServer, WelcomeInfo};
        let generation = MappedThemeSnapshot::open(&theme_path)?.generation();
        if MappedGlyphAtlas::open(&glyph_path)?.generation() != generation
            || MappedIconAtlas::open(&icon_path)?.generation() != generation
        {
            return Err("theme and atlas generations differ".into());
        }
        let welcome = WelcomeInfo {
            daemon_pid: std::process::id(),
            generation,
            theme_path: theme_path.to_string_lossy().into_owned(),
            glyph_atlas_path: glyph_path.to_string_lossy().into_owned(),
            icon_atlas_path: icon_path.to_string_lossy().into_owned(),
        };
        let server = DaemonServer::bind(socket_path, welcome)?;
        wait_for_shutdown(signals)?;
        server.shutdown();
    }

    Ok(())
}

#[cfg(not(unix))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "byardd requires Unix peer credentials and sockets",
    )
    .into())
}

// Block termination signals before starting worker threads so the main thread
// can wait for them without a timer or an asynchronous signal handler.
#[cfg(unix)]
#[allow(unsafe_code)]
fn shutdown_signals() -> std::io::Result<libc::sigset_t> {
    // SAFETY: all pointers refer to valid local signal sets.
    unsafe {
        let mut signals = std::mem::zeroed();
        if libc::sigemptyset(&raw mut signals) != 0
            || libc::sigaddset(&raw mut signals, libc::SIGINT) != 0
            || libc::sigaddset(&raw mut signals, libc::SIGTERM) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let result =
            libc::pthread_sigmask(libc::SIG_BLOCK, &raw const signals, std::ptr::null_mut());
        if result != 0 {
            return Err(std::io::Error::from_raw_os_error(result));
        }
        Ok(signals)
    }
}

#[cfg(unix)]
#[allow(unsafe_code)]
fn wait_for_shutdown(signals: libc::sigset_t) -> std::io::Result<()> {
    let mut signal = 0;
    // SAFETY: signals is initialized and signal points to writable storage.
    let result = unsafe { libc::sigwait(&raw const signals, &raw mut signal) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(result))
    }
}
